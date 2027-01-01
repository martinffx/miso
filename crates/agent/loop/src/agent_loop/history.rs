//! The histories of finished Subagents, which the root reads from their logs when asked and keeps
//! in a Session Cache.

use crate::command::ReadReply;
use miso_core::protocol::AgentError;
use miso_core::session_cache::SessionCache;
use miso_core::types::Session;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::task::{Id, JoinSet};
use tokio::time::Instant;
use uuid::Uuid;

/// A replay running on a blocking thread, and who waits for it.
struct Load {
    task: Id,
    waiting: Vec<ReadReply>,
}

#[derive(Default)]
pub(super) struct History {
    cache: SessionCache<Uuid, Arc<Session>>,
    loading: HashMap<Uuid, Load>,
    tasks: JoinSet<Result<Session, AgentError>>,
}

impl History {
    /// Answers `reply` with Subagent `id`'s Session: at once when it is cached, else when the
    /// replay of its log, which `load` does, has ended. One replay answers all who wait for it.
    pub(super) fn read(
        &mut self,
        id: Uuid,
        reply: ReadReply,
        load: impl FnOnce() -> Result<Session, AgentError> + Send + 'static,
    ) {
        if let Some(session) = self.cache.get(&id, now()) {
            // The asker may have gone, here and below.
            let _ = reply.send(Ok(Arc::clone(session)));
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

    /// Subagent `session` was messaged again and its own loop has started: the cached copy and any
    /// load still running are out of date. Who waits is answered with that loop's Session.
    pub(super) fn restarted(&mut self, session: &Session) {
        self.cache.remove(&session.id());
        if let Some(load) = self.loading.remove(&session.id()) {
            let session = Arc::new(session.clone());
            for reply in load.waiting {
                let _ = reply.send(Ok(Arc::clone(&session)));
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
                Err(error) => self.loaded(error.id(), Err(AgentError::Other(error.to_string()))),
            },
            () = expiry => self.cache.drop_unused(now()),
        }
    }

    /// A load that `restarted` overtook is no longer listed, and is ignored.
    fn loaded(&mut self, task: Id, loaded: Result<Session, AgentError>) {
        let Some(id) = self
            .loading
            .iter()
            .find_map(|(id, load)| (load.task == task).then_some(*id))
        else {
            return;
        };
        let loaded = loaded.map(Arc::new);
        if let Ok(session) = &loaded {
            self.cache.insert(id, Arc::clone(session), now());
        }
        for reply in self.loading.remove(&id).into_iter().flat_map(|l| l.waiting) {
            let _ = reply.send(loaded.clone());
        }
    }
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

#[cfg(test)]
mod tests;
