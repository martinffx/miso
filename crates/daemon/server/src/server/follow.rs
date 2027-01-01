//! A Client's follow of one root and the Subagents it asks for: every feed's updates, merged into
//! one ordered stream of `session/update` messages.
//!
//! Each feed has one read outstanding at a time, so a feed's own updates keep their order. Across
//! feeds the order that matters is kept by hand: a Subagent's `Committed` lines follow the root's
//! `ChildStarted`, and its last updates come before the root's `ChildEnded`. The root announces a
//! Subagent's end only after the Subagent wrote its last line, so everything the Subagent will ever
//! send is already queued on its feed by then, and the feed closes by itself when its Live Session
//! drops: the Server holds the root's `ChildEnded` until the Subagent's feed reads `Closed`.
//!
//! A Subagent the root announces with `ChildStarted` is caught up and followed at once. One that
//! the attach list named is followed only when the Client asks for it with `subagent`, which takes
//! the follow of that Subagent over: `ChildEnded` then passes at once for a Subagent the Server is
//! not on the current Assignment of.
//!
//! The root's feed ends: `Closed`, and nothing more is followed. Any feed falls behind, or a
//! Subagent cannot be caught up: `Lagged`, and nothing more is followed, because the Client attaches
//! again and starts from a snapshot of the root and the list of its Subagents. `Lagged` always
//! names the root, the Session the Client attaches again, whichever feed fell behind. A Subagent's
//! feed ends: that Subagent is no longer followed, and no `Closed` is sent, because the root's
//! `ChildEnded` already says so.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;

use futures::stream::{FuturesUnordered, StreamExt};
use uuid::Uuid;

use super::attach::attach_snapshot;
use super::read::{finished_lines, finished_session, take_start};
use miso_client::{ChildSnapshot, RpcError, ServerMessage, Update, progress};
use miso_core::protocol::AgentError;
use miso_core::session_log::LogLine;
use miso_core::session_log::Seq;
use miso_core::session_log::SessionUpdate;
use miso_core::types::{ContextBreakdown, LiveChange, RunOutcome, Session};
use miso_session::SessionStore;
use miso_session::{Attachment, ChildFeeds, FeedHandle, Lagged, Start};
use std::sync::Arc;

type Pending = Pin<Box<dyn Future<Output = Step> + Send>>;

/// A follow's generation for one Subagent: a step or an attachment of an older one is dropped.
type Generation = u64;

/// The root's generation, which never changes: the root is never taken over.
const ROOT_GENERATION: Generation = 0;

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
        generation: Generation,
        attachment: Attachment,
        read: Read,
    },
    /// A Subagent `ChildStarted` announced has been caught up, or could not be.
    Joined {
        id: Uuid,
        generation: Generation,
        caught: Option<Caught>,
    },
}

/// A Subagent's lines so far and, for a running one, the live state captured with those lines
/// and the feed of subsequent updates. A finished one's breakdown arrives with `ChildEnded`.
struct Caught {
    lines: Vec<LogLine>,
    attachment: Option<Attachment>,
}

/// A Subagent the Server follows.
#[derive(Clone, Copy)]
struct Following {
    generation: Generation,
    /// The Assignment its feed was on when the follow attached, which `ChildEnded` of an earlier
    /// one does not end.
    assignment: Option<u32>,
}

/// The root's feed, parked until an ended Subagent's feed has closed and its updates have been
/// sent, so that they come before the root's `ChildEnded`.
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
    /// The Subagents still followed, by their generation.
    running: HashMap<Uuid, Following>,
    /// The Assignment number last announced for each Subagent, from the attach list and then from
    /// `ChildStarted`.
    announced: HashMap<Uuid, u32>,
    /// The next generation to hand a Subagent's follow.
    next_generation: Generation,
    held: Option<Held>,
    /// `Lagged` or `Closed` was sent: nothing more is followed.
    stopped: bool,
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
            running: HashMap::new(),
            announced: HashMap::new(),
            next_generation: 1,
            held: None,
            stopped: false,
        }
    }

    /// Records the Assignment number each Subagent of the attach list is on, so that a
    /// `ChildEnded` of an earlier one passes at once.
    pub(super) fn listed(&mut self, announced: impl IntoIterator<Item = (Uuid, u32)>) {
        self.announced.extend(announced);
    }

    /// Sends `update` about Session `id` before anything the feeds bring.
    pub(super) fn send(&mut self, id: Uuid, update: Update) {
        self.outbox.push_back(ServerMessage::SessionUpdate {
            session_id: id,
            update,
        });
    }

    /// Whether this follow has sent `Lagged` or `Closed`: nothing more is followed, and the Client
    /// attaches again.
    pub(super) fn stopped(&self) -> bool {
        self.stopped
    }

    /// Follows the feed `attachment` started, of the root.
    pub(super) fn watch(&mut self, attachment: Attachment) {
        self.read(self.root, ROOT_GENERATION, attachment);
    }

    /// Follows `attachment` as `generation` of its Subagent, recording the Assignment it is on.
    /// An attachment of a generation the Server has left is dropped.
    fn follow(&mut self, generation: Generation, attachment: Attachment) {
        let id = attachment.session_id;
        match self.running.get_mut(&id) {
            Some(following) if following.generation == generation => {
                following.assignment = attachment.assignment_number
            }
            _ => return,
        }
        self.release_end(id);
        self.read(id, generation, attachment);
    }

    fn read(&mut self, id: Uuid, generation: Generation, mut attachment: Attachment) {
        self.pending.push(Box::pin(async move {
            let read = attachment.recv().await.into();
            Step::Feed {
                id,
                generation,
                attachment,
                read,
            }
        }));
    }

    /// Whether `generation` is still the one followed for `id`. The root is never taken over.
    fn current(&self, id: Uuid, generation: Generation) -> bool {
        id == self.root
            || self
                .running
                .get(&id)
                .is_some_and(|f| f.generation == generation)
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
            Step::Joined {
                id,
                generation,
                caught,
            } => {
                if !self.current(id, generation) {
                    return;
                }
                let Some(Caught { lines, attachment }) = caught else {
                    self.stop_with(Update::Lagged);
                    return;
                };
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
                        self.follow(generation, attachment);
                    }
                    None => self.child_done(id),
                }
            }
            Step::Feed {
                id,
                generation,
                attachment,
                read,
            } => {
                if !self.current(id, generation) {
                    return;
                }
                match read {
                    Read::Lagged => self.stop_with(Update::Lagged),
                    Read::Closed if id == self.root => self.stop_with(Update::Closed),
                    Read::Closed => self.child_done(id),
                    Read::Update(update) => self.forward(id, generation, attachment, update),
                }
            }
        }
    }

    fn forward(
        &mut self,
        id: Uuid,
        generation: Generation,
        attachment: Attachment,
        update: SessionUpdate,
    ) {
        let mut ended = None;
        if id == self.root
            && let SessionUpdate::Live { change, .. } = &update
        {
            match change {
                LiveChange::ChildStarted {
                    session_id,
                    delegation,
                } => {
                    self.announced
                        .insert(*session_id, delegation.assignment_number());
                    self.join(*session_id);
                }
                LiveChange::ChildEnded { session_id, .. } => ended = Some(*session_id),
                _ => {}
            }
        }
        let message = ServerMessage::SessionUpdate {
            session_id: id,
            update: update.into(),
        };
        match ended.filter(|child| self.holds(*child)) {
            // The Subagent's last updates are queued ahead of this one: its reads send them until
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
                self.read(id, generation, attachment);
            }
        }
    }

    /// Whether the root's `ChildEnded` of `child` waits for the Subagent's feed to close. It does
    /// not when the Server is following an Assignment later than the one last announced: the end
    /// is an old one, and the Subagent goes on.
    fn holds(&self, child: Uuid) -> bool {
        let Some(following) = self.running.get(&child) else {
            return false;
        };
        match (self.announced.get(&child), following.assignment) {
            (Some(announced), Some(followed)) => followed <= *announced,
            _ => true,
        }
    }

    /// Catches up on a Subagent the root has announced, and follows it if it is still running.
    fn join(&mut self, child: Uuid) {
        if self.running.contains_key(&child) {
            return;
        }
        let generation = self.generation();
        self.running.insert(
            child,
            Following {
                generation,
                assignment: None,
            },
        );
        let (feed, store, root) = (self.children.get(child), self.store.clone(), self.root);
        self.pending.push(Box::pin(async move {
            Step::Joined {
                id: child,
                generation,
                caught: catch_up(feed, &store, root, child).await,
            }
        }));
    }

    /// A fresh generation for one Subagent's follow.
    fn generation(&mut self) -> Generation {
        let generation = self.next_generation;
        self.next_generation += 1;
        generation
    }

    /// Stops following `child`, and sends the root's `ChildEnded` that waited for it.
    pub(super) fn child_done(&mut self, child: Uuid) {
        self.running.remove(&child);
        self.release_end(child);
    }

    /// Sends the root's `ChildEnded` held for `child`, and reads the root again. A held end is
    /// only of an Assignment the Server is still on: when it is following a later one, the end is
    /// an old one and passes at once.
    fn release_end(&mut self, child: Uuid) {
        if self.holds(child) {
            return;
        }
        if self.held.as_ref().is_some_and(|held| held.child == child)
            && let Some(Held { ended, root, .. }) = self.held.take()
        {
            self.outbox.push_back(ended);
            self.read(self.root, ROOT_GENERATION, root);
        }
    }

    /// Ends the follow after `update` about the root, which the Client answers by attaching again.
    fn stop_with(&mut self, update: Update) {
        self.pending.clear();
        self.running.clear();
        self.held = None;
        self.stopped = true;
        self.send(self.root, update);
    }

    /// Answers a Client's request for one Subagent `child` of the root. Takes the follow of that Subagent over: a fresh generation, the
    /// messages already queued for it dropped, its tool progress queued, and its feed read on from
    /// the snapshot. A finished Subagent's Session is read from its log, and any `ChildEnded` the
    /// root's feed was holding for it is sent.
    ///
    /// A failed read leaves the follow of `child` as it was.
    pub(super) async fn subagent(&mut self, child: Uuid) -> Result<ChildSnapshot, RpcError> {
        let Some(feed) = self.children.get(child) else {
            let (seq, session) = finished_session(&self.store, self.root, child)
                .await
                .map_err(super::read::subagent_error)?;
            let snapshot = match self.children.unfollowed(child) {
                Some(held) => snapshot_of(child, seq, session, &held),
                None => finished_snapshot(child, seq, session, self.children.report(child)),
            };
            // The answer is newer than what is queued, and nothing is followed any more: a held
            // end for it has nothing left to wait for.
            self.take_over(child);
            self.child_done(child);
            return Ok(snapshot);
        };
        let (attachment, seq, session) = attach_snapshot(&feed).await?;
        let generation = self.take_over(child);
        for update in progress(&session, seq) {
            self.send(child, update);
        }
        let live = session.live().clone();
        let snapshot = ChildSnapshot::of(child, seq, *session, &live);
        self.follow(generation, attachment);
        Ok(snapshot)
    }

    /// Takes the follow of `child` over: a fresh generation, and the messages already queued for it
    /// dropped, because the answer's Snapshot is newer than they are.
    fn take_over(&mut self, child: Uuid) -> Generation {
        self.outbox.retain(|message| {
            !matches!(
                message,
                ServerMessage::SessionUpdate { session_id, .. } if *session_id == child
            )
        });
        let generation = self.generation();
        self.running.insert(
            child,
            Following {
                generation,
                assignment: None,
            },
        );
        generation
    }
}

/// A finished Subagent's Session as the Client is told it: the one its log holds, with the error
/// of its outcome and the report its loop left, when that is of the same Assignment.
fn finished_snapshot(
    child: Uuid,
    seq: Seq,
    session: Session,
    report: Option<(u32, Arc<ContextBreakdown>)>,
) -> ChildSnapshot {
    let mut live = session.live().clone();
    if let Some(run) = session.delegation() {
        if let Some(RunOutcome::Failed { error, .. }) = run.outcome() {
            live.set_error(AgentError::Other(error.clone()));
        }
        if let Some((number, breakdown)) = report
            && number == run.assignment_number()
        {
            live.set_context_breakdown(breakdown);
        }
    }
    ChildSnapshot::of(child, seq, session, &live)
}

/// A Subagent with no feed that the root still holds: one not started yet, or one that died. Its
/// log may be behind, so the live state is the held one.
fn snapshot_of(child: Uuid, seq: Seq, session: Session, held: &Session) -> ChildSnapshot {
    // The Subagent's log can advance between the held Session and its own read.
    let matching = held
        .delegation()
        .zip(session.delegation())
        .is_some_and(|(previous, latest)| {
            previous.is_settled() && previous.assignment_number() == latest.assignment_number()
        });
    let mut snapshot = ChildSnapshot::of(child, seq, session, held.live());
    if !matching {
        snapshot.context_breakdown = None;
    }
    snapshot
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

// review-decision: catch-up sends a Subagent's committed lines, then the active Provider Pause
// and latest Context Breakdown captured at that sequence. Either can arrive before the
// Server joins the feed. If the Subagent has already finished, ChildEnded carries its final
// breakdown. Other early Live Changes, including the first Mode and an early Error, are
// still omitted. A Client joining mid-turn sees the turn when it commits. ChildEnded
// reports failure, and reattaching restores the error for the Transcript. Reconsider if
// a Client needs earlier errors, mid-turn text or another live field before reattaching.
/// What a running or finished Subagent has logged so far, and its feed if it is still running (its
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
            .subagent(child.id())
            .await
            .unwrap();

        assert_eq!((snapshot.seq, snapshot.session), (1, child));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    mod pause;
    mod request;
    mod restart;
}
