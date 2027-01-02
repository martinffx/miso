//! The histories of finished Subagents, which the root reads from their logs when asked and keeps
//! in a Session Cache.

use crate::command::{Command, Followed, Read, ReadError, ReadReply};
use miso_core::session_cache::SessionCache;
use miso_core::session_log::Seq;
use miso_core::types::Session;
use miso_session::{ChildFeeds, FeedHandle};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::{Id, JoinSet};
use tokio::time::Instant;
use uuid::Uuid;

/// A Subagent's Session as its log holds it, and the seq of the log's last line.
type Logged = (Seq, Arc<Session>);

/// A replay running on a blocking thread, and who waits for it.
struct Load {
    task: Id,
    waiting: Vec<ReadReply>,
}

#[derive(Default)]
pub(super) struct History {
    cache: SessionCache<Uuid, Logged>,
    loading: HashMap<Uuid, Load>,
    tasks: JoinSet<Result<(Seq, Session), ReadError>>,
    /// The Subagents of the root, which hold what no log does.
    children: ChildFeeds,
}

impl History {
    /// Answers `reply` with Subagent `id` of `children`, which has no feed: at once when its log
    /// is cached, else when the replay of it, which `load` does, has ended. One replay answers
    /// all who wait for it.
    pub(super) fn read(
        &mut self,
        children: &ChildFeeds,
        id: Uuid,
        reply: ReadReply,
        load: impl FnOnce() -> Result<(Seq, Session), ReadError> + Send + 'static,
    ) {
        self.children = children.clone();
        if let Some(logged) = self.cache.get(&id, now()) {
            // The asker may have gone, here and below.
            let _ = reply.send(Ok(stored(children, id, logged)));
            return;
        }
        self.loading
            .entry(id)
            .or_insert_with(|| Load {
                task: self.tasks.spawn_blocking(load).id(),
                waiting: Vec::new(),
            })
            .waiting
            .push(reply);
    }

    /// Subagent `id` was messaged again and its own loop has started, with a feed in `children`:
    /// the cached copy and any load still running are out of date. Who waits follows that loop.
    pub(super) fn restarted(&mut self, children: &ChildFeeds, id: Uuid) {
        self.cache.remove(&id);
        if let Some(feed) = children.get(id)
            && let Some(load) = self.loading.remove(&id)
        {
            for reply in load.waiting {
                // A loop that just started has its history.
                if let Some(attachment) = feed.follow() {
                    let _ = reply.send(Ok(Read::Followed(Followed::new(attachment))));
                }
            }
        }
    }

    /// Takes in the next load to end, or drops what is unused once its TTL has passed. With
    /// nothing loading and nothing cached it never resolves. Safe to cancel.
    pub(super) async fn step(&mut self) {
        let next_drop = self.cache.next_drop();
        let expiry = async {
            match next_drop {
                Some(at) => tokio::time::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(ended) = self.tasks.join_next_with_id() => match ended {
                Ok((task, loaded)) => self.loaded(task, loaded),
                Err(error) => self.loaded(error.id(), Err(ReadError::Io(error.to_string()))),
            },
            () = expiry => self.cache.drop_unused(now()),
        }
    }

    /// A load that `restarted` overtook is no longer listed, and is ignored.
    fn loaded(&mut self, task: Id, loaded: Result<(Seq, Session), ReadError>) {
        let Some(id) = self
            .loading
            .iter()
            .find_map(|(id, load)| (load.task == task).then_some(*id))
        else {
            return;
        };
        let loaded = loaded.map(|(seq, session)| (seq, Arc::new(session)));
        if let Ok(logged) = &loaded {
            self.cache.insert(id, logged.clone(), now());
        }
        for reply in self.loading.remove(&id).into_iter().flat_map(|l| l.waiting) {
            let answer = loaded
                .as_ref()
                .map(|logged| stored(&self.children, id, logged))
                .map_err(Clone::clone);
            let _ = reply.send(answer);
        }
    }
}

fn stored(children: &ChildFeeds, id: Uuid, (seq, session): &Logged) -> Read {
    Read::Stored {
        seq: *seq,
        session: Arc::clone(session),
        live: Box::new(children.stored_live(id, session)),
    }
}

/// Runs `startup`, which can take as long as an MCP server does to connect, and answers the reads
/// of root `feed` meanwhile. Every other command is put in `held`, in the order it arrived.
pub(super) async fn serve_reads_during<T>(
    startup: impl Future<Output = T>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    feed: &FeedHandle,
    root: Uuid,
    held: &mut VecDeque<Command>,
) -> T {
    let mut startup = std::pin::pin!(startup);
    let mut open = true;
    loop {
        tokio::select! {
            biased;
            done = &mut startup => return done,
            command = commands.recv(), if open => match command {
                // A loop starting up has its history.
                Some(Command::Read { session_id, reply }) if session_id == root => {
                    if let Some(attachment) = feed.follow() {
                        let _ = reply.send(Ok(Read::Followed(Followed::new(attachment))));
                    }
                }
                Some(command) => held.push_back(command),
                None => open = false,
            },
        }
    }
}

/// The next command: one `held` back, else one from `commands`. Safe to cancel.
pub(super) async fn next_command(
    held: &mut VecDeque<Command>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> Option<Command> {
    match held.pop_front() {
        Some(command) => Some(command),
        None => commands.recv().await,
    }
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

#[cfg(test)]
mod tests;
