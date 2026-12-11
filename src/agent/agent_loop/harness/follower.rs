//! A test-only follower of a loop's Feed: an attachment and the Replica folded from it, with no
//! background task. It does what a Client does, so a loop test waits on what the daemon would
//! serve.
//!
//! A read drains what the Feed has already broadcast. A request's commits are broadcast before
//! its reply is delivered, so a read right after an awaited reply is deterministic.

use super::TIMEOUT;
use crate::agent::live_session::attach::{Attachment, FeedHandle, Lagged, SessionUpdate, Start};
use crate::agent::replica::Replica;
use crate::agent::types::{LiveChange, Session};
use futures::FutureExt;
use uuid::Uuid;

/// How often a child that has no Feed yet is looked for again.
const CHILD_POLL: std::time::Duration = std::time::Duration::from_millis(5);

pub(in crate::agent::agent_loop) struct Follower {
    feed: FeedHandle,
    updates: Attachment,
    replica: Replica,
    /// The Feed closed and attaching again found the same Session: nothing more will arrive.
    ended: bool,
    /// The last attach after a close found the same Session, and nothing has arrived since.
    reattached_same: bool,
    /// The children the root announced, in launch order. A root's Feed carries only that a child
    /// started (its own Feed carries the child), so this is where a test learns a child's id.
    started: Vec<Uuid>,
    /// Child Feeds already found. A child's entry leaves the root's `ChildFeeds` when its loop
    /// ends, so a later wait on a finished child attaches through the handle kept here.
    child_feeds: std::collections::HashMap<Uuid, FeedHandle>,
}

impl Follower {
    /// Attaches now, so nothing the loop publishes after this is missed.
    pub(in crate::agent::agent_loop) fn attach(feed: FeedHandle) -> Self {
        let (updates, replica) = start(&feed);
        Self {
            feed,
            updates,
            replica,
            ended: false,
            reattached_same: false,
            started: Vec::new(),
            child_feeds: std::collections::HashMap::new(),
        }
    }

    /// The Session folded from everything the Feed has broadcast so far.
    pub(in crate::agent::agent_loop) fn session(&mut self) -> Session {
        self.drain();
        self.replica.session().clone()
    }

    /// Waits until the folded Session satisfies `pred` and returns it.
    pub(in crate::agent::agent_loop) async fn session_until(
        &mut self,
        pred: impl FnMut(&Session) -> bool,
    ) -> Session {
        self.session_until_within(TIMEOUT, pred).await
    }

    /// Like `session_until`, giving up when nothing arrives for `patience`.
    pub(in crate::agent::agent_loop) async fn session_until_within(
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
                !self.ended,
                "the Feed closed before the Session reached the expected state"
            );
            // A Feed that closed and showed the same Session may be about to show a new one that
            // a Snapshot taken in between lacks and nothing announces, so look again as it waits.
            let wait = deadline.saturating_duration_since(tokio::time::Instant::now());
            let wait = if self.reattached_same {
                wait.min(CHILD_POLL)
            } else {
                wait
            };
            match tokio::time::timeout(wait, self.updates.recv()).await {
                Ok(step) => {
                    self.step(step);
                }
                Err(_) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "published Session reached the expected state"
                    );
                    if self.reattached_same {
                        self.look_again();
                    }
                }
            }
        }
    }

    /// Waits until the root has announced `count` children and returns the id of the last one.
    pub(in crate::agent::agent_loop) async fn child_started(&mut self, count: usize) -> Uuid {
        loop {
            self.drain();
            if let Some(id) = self.started.get(count - 1) {
                return *id;
            }
            assert!(
                !self.ended,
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
    pub(in crate::agent::agent_loop) async fn attach_child(&mut self, id: Uuid) -> Follower {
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

    /// Waits until child `id`'s own Feed shows a Session that satisfies `pred` and returns it.
    pub(in crate::agent::agent_loop) async fn child_until(
        &mut self,
        id: Uuid,
        pred: impl FnMut(&Session) -> bool,
    ) -> Session {
        self.attach_child(id).await.session_until(pred).await
    }

    /// Folds what the Feed already holds, without waiting.
    fn drain(&mut self) {
        while !self.ended {
            match self.updates.recv().now_or_never() {
                Some(step) => self.step(step),
                None => break,
            }
        }
    }

    fn step(&mut self, step: Result<Option<SessionUpdate>, Lagged>) {
        match step {
            Ok(Some(update)) => {
                self.reattached_same = false;
                if let SessionUpdate::Live {
                    change: LiveChange::ChildStarted { session_id, .. },
                    ..
                } = &update
                {
                    self.started.push(*session_id);
                }
                if self.replica.apply(update).is_err() {
                    self.resync();
                }
            }
            // A gap: only a Snapshot closes it.
            Err(Lagged(_)) => self.resync(),
            // The Feed closed: a new Session (`/new`) is followed by attaching again. The same
            // Session behind a Feed that is closed again has ended.
            Ok(None) => {
                // Always attach again: a close can be a turnless root's log deleted or `/clear`,
                // and only the Session id says which. Closed twice behind the same Session is
                // an end.
                let closed_before = self.reattached_same;
                self.look_again();
                if closed_before && self.reattached_same {
                    self.ended = true;
                }
            }
        }
    }

    /// Attaches again for a Snapshot and notes whether it shows the Session it replaces.
    fn look_again(&mut self) {
        let before = self.updates.session_id;
        self.resync();
        self.reattached_same = self.updates.session_id == before;
    }

    fn resync(&mut self) {
        (self.updates, self.replica) = start(&self.feed);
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
