//! A test-only follower of a loop's Feed: an attachment and the Replica folded from it, with no
//! background task. It does what a Client does, so a loop test waits on what the daemon would
//! serve.
//!
//! A read drains what the Feed has already broadcast. A request's commits are broadcast before
//! its reply is delivered, so a read right after an awaited reply is deterministic.

use super::TIMEOUT;
use futures::FutureExt;
use miso_core::replica::Replica;
use miso_core::session_log::SessionUpdate;
use miso_core::types::{LiveChange, Session};
use miso_session::{Attachment, FeedHandle, Lagged, Start};
use uuid::Uuid;

/// How often a child that has no Feed yet is looked for again.
const CHILD_POLL: std::time::Duration = std::time::Duration::from_millis(5);

/// Whether the Feed can still send.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    Following,
    /// The Feed closed and attaching again found the same Session behind a Feed that is closed:
    /// nothing more will arrive.
    Ended,
}

pub struct Follower {
    feed: FeedHandle,
    updates: Attachment,
    replica: Replica,
    link: Link,
    /// The children the root announced, in launch order. A root's Feed carries only that a child
    /// started (its own Feed carries the child), so this is where a test learns a child's id.
    started: Vec<Uuid>,
    /// Child Feeds already found. A child's entry leaves the root's `ChildFeeds` when its loop
    /// ends, so a later wait on a finished child attaches through the handle kept here.
    child_feeds: std::collections::HashMap<Uuid, FeedHandle>,
}

impl Follower {
    /// Attaches now, so nothing the loop publishes after this is missed.
    pub fn attach(feed: FeedHandle) -> Self {
        let (updates, replica) = start(&feed);
        Self {
            feed,
            updates,
            replica,
            link: Link::Following,
            started: Vec::new(),
            child_feeds: std::collections::HashMap::new(),
        }
    }

    /// The Session folded from everything the Feed has broadcast so far.
    pub fn session(&mut self) -> Session {
        self.drain();
        self.replica.session().clone()
    }

    /// Waits until the folded Session satisfies `pred` and returns it.
    pub async fn session_until(&mut self, pred: impl FnMut(&Session) -> bool) -> Session {
        self.session_until_within(TIMEOUT, pred).await
    }

    /// Like `session_until`, giving up `patience` from now.
    pub async fn session_until_within(
        &mut self,
        patience: std::time::Duration,
        mut pred: impl FnMut(&Session) -> bool,
    ) -> Session {
        let deadline = tokio::time::Instant::now() + patience;
        loop {
            self.drain();
            if pred(self.replica.session()) {
                return self.replica.session().clone();
            }
            assert!(
                self.link == Link::Following,
                "the Feed closed before the Session reached the expected state"
            );
            match tokio::time::timeout(
                deadline.saturating_duration_since(tokio::time::Instant::now()),
                self.updates.recv(),
            )
            .await
            {
                Ok(step) => {
                    self.step(step);
                }
                Err(_) => panic!("timed out waiting for the Session to reach the expected state"),
            }
        }
    }

    /// Waits until the root has announced `count` children and returns the id of the last one.
    pub async fn child_started(&mut self, count: usize) -> Uuid {
        loop {
            self.drain();
            if let Some(id) = self.started.get(count - 1) {
                return *id;
            }
            assert!(
                self.link == Link::Following,
                "the Feed closed before {count} children started"
            );
            let step = tokio::time::timeout(TIMEOUT, self.updates.recv())
                .await
                .expect("the root announced the child");
            self.step(step);
        }
    }

    /// Attaches to child `id`'s own Feed now, waiting for the child to have one. The attachment
    /// outlives the child's removal from the root's `ChildFeeds`, so attach before the cause of
    /// the child finishing and wait on the result.
    pub async fn attach_child(&mut self, id: Uuid) -> Follower {
        let feed = match self.child_feeds.get(&id) {
            Some(feed) => feed.clone(),
            None => {
                let feed = tokio::time::timeout(TIMEOUT, async {
                    loop {
                        if let Some(feed) = self.feed.children().get(id) {
                            return feed;
                        }
                        tokio::time::sleep(CHILD_POLL).await;
                    }
                })
                .await
                .expect("the child's Feed is running");
                self.child_feeds.insert(id, feed.clone());
                feed
            }
        };
        Self::attach(feed)
    }

    /// The root's Subagents that its turns hold no result of.
    pub fn child_feeds(&self) -> miso_session::ChildFeeds {
        self.feed.children()
    }

    /// The last line child `id` has committed, while it runs. It may not be in its log yet.
    pub fn child_seq(&self, id: Uuid) -> Option<u64> {
        let (updates, _) = start(&self.feed.children().get(id)?);
        match updates.start {
            Start::Snapshot { seq, .. } => Some(seq),
            _ => None,
        }
    }

    /// Waits until child `id`'s own Feed shows a Session that satisfies `pred` and returns it.
    pub async fn child_until(&mut self, id: Uuid, pred: impl FnMut(&Session) -> bool) -> Session {
        self.attach_child(id).await.session_until(pred).await
    }

    /// Folds what the Feed already holds, without waiting. The read is exempt from tokio's
    /// cooperative budget, which would otherwise cut the fold short and leave a partial Session.
    fn drain(&mut self) {
        while self.link == Link::Following {
            match tokio::task::coop::unconstrained(self.updates.recv()).now_or_never() {
                Some(step) => self.step(step),
                None => break,
            }
        }
    }

    fn step(&mut self, step: Result<Option<SessionUpdate>, Lagged>) {
        match step {
            Ok(Some(update)) => {
                if let SessionUpdate::Live {
                    change: LiveChange::ChildStarted { session_id, .. },
                    ..
                } = &update
                {
                    self.started.push(*session_id);
                }
                if self.replica.apply(&update).is_err() {
                    self.resync();
                }
            }
            // A gap: only a Snapshot closes it.
            Err(Lagged(_)) => self.resync(),
            // The Feed closed: attach again. A close can be a turnless root's log deleted, which
            // leaves a live Feed behind the same Session. Only a Feed that is closed again behind
            // the same Session has ended.
            Ok(None) => {
                let before = self.updates.session_id;
                self.resync();
                if self.updates.session_id == before && self.updates.updates.is_closed() {
                    self.link = Link::Ended;
                }
            }
        }
    }

    fn resync(&mut self) {
        (self.updates, self.replica) = start(&self.feed);
        // A child started before the Snapshot was announced before it, so learn it from the
        // root's Subagents too.
        for child in self.feed.children().sessions() {
            let id = child.session.id();
            if !self.started.contains(&id) {
                self.started.push(id);
            }
        }
    }
}

/// An attachment from a Snapshot, and the Replica of it. Attaching with no seq reads no log, so
/// it does not wait.
fn start(feed: &FeedHandle) -> (Attachment, Replica) {
    let updates = feed
        .attach(None)
        .now_or_never()
        .expect("attaching for a Snapshot does not wait")
        .expect("the Feed can be attached");
    let Start::Snapshot { seq, session } = &updates.start else {
        unreachable!("a Feed attached with no seq starts from a Snapshot");
    };
    let replica = Replica::new(*seq, (**session).clone());
    (updates, replica)
}
