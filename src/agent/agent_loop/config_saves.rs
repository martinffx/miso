//! Config saves: the env-lock refusal, the serialized save queue and publishing the shared config.
//!
//! The loop applies a `/config` Set live and asks here whether it may save: `request` refuses
//! (with a published error) when no config is loaded or an environment variable locks the key,
//! `SaveQueue::commit` starts the save once the live change took effect. A finished save goes to
//! the config owner, which every root follows: `SaveQueue::next` yields each config the owner
//! published, whichever root saved it, and `publish` puts it on the Session.

use super::send_error;
use crate::agent::config_owner::{ConfigFollow, ConfigOwner};
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::AgentError;
use crate::agent::types::LiveChange;
use crate::agent::types::event::Rejection;
use crate::config::{self, ConfigState, Setting};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::task::JoinSet;

/// A `/config` Set that passed the env-lock check, holding where it would be saved.
pub(super) struct SaveRequest {
    setting: Setting,
    path: PathBuf,
}

impl SaveRequest {
    pub(super) fn setting(&self) -> &Setting {
        &self.setting
    }
}

/// The published config's save path for `setting`, unless none is loaded or an environment
/// variable locks the key; both report an error and leave the file alone. Only the root holds a
/// config; children never reach here (`child_action_allowed`).
pub(super) fn request(setting: Setting, live: &mut LiveSession) -> Option<SaveRequest> {
    let key = setting.key();
    let Some(state) = live.session().live().config().cloned() else {
        send_error(live, AgentError::Config("no config is loaded".into()));
        live.record_rejection(Rejection::ConfigMissing);
        return None;
    };
    if let Some(lock) = state.env_locks.get(&key) {
        let rejection = Rejection::ConfigLocked {
            key: key.to_string(),
            var: lock.var.to_string(),
        };
        send_error(live, AgentError::Config(rejection.to_string()));
        live.record_rejection(rejection);
        return None;
    }
    Some(SaveRequest {
        setting,
        path: state.path.to_path_buf(),
    })
}

/// Config saves run off the loop, one at a time and in the order asked, so each re-reads the file
/// the previous one wrote and completions publish in order, under the same lock. It also follows the config owner, so
/// a save finished by another root reaches this Session too.
#[derive(Default)]
pub(super) struct SaveQueue {
    running: JoinSet<()>,
    waiting: VecDeque<SaveRequest>,
    /// None for a loop with no config loaded, which never saves.
    config: Option<ConfigFollow>,
}

impl SaveQueue {
    pub(super) fn new(config: Option<ConfigFollow>) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// Starts the save now, or queues it behind the one running.
    pub(super) fn commit(&mut self, request: SaveRequest) {
        if self.running.is_empty() {
            self.spawn(request);
        } else {
            self.waiting.push_back(request);
        }
    }

    fn spawn(&mut self, SaveRequest { setting, path }: SaveRequest) {
        let key = setting.key();
        let owner = self.config.as_ref().map(ConfigFollow::owner);
        let model_names = owner
            .as_ref()
            .map(ConfigOwner::model_names)
            .unwrap_or_default();
        let providers = owner
            .as_ref()
            .map(ConfigOwner::providers)
            .unwrap_or_else(|| Arc::new(crate::config::ProviderTable::built_in()));
        self.running.spawn_blocking(move || {
            let write = || {
                config::save(&path, &setting, &providers, &model_names)
                    .map_err(|error| error.to_string())
            };
            match owner {
                // Saved and published under the owner's lock: another root saving the same file
                // waits, and its result cannot be published before this one.
                Some(owner) => owner.save(key, write),
                // review-decision: with no config owner the save writes the file and publishes
                // nothing — only bare test loops (LoopConfig::new) run without an owner; every root
                // the Host starts has one. Reconsider if a production loop can run without a
                // ConfigFollow: then let SaveRequest carry the owner so this arm cannot exist.
                None => drop(write()),
            }
        });
    }

    /// True while a config can arrive. A loop with no config loaded never saves and has nothing
    /// to wait on.
    pub(super) fn listening(&self) -> bool {
        self.config.is_some()
    }

    /// The next config the owner published, once a save of this loop finished or another root's
    /// did; a finished save starts the one queued behind it.
    pub(super) async fn next(&mut self) -> Option<Arc<ConfigState>> {
        let config = self.config.as_mut()?;
        let saved = tokio::select! {
            done = self.running.join_next(), if !self.running.is_empty() => done,
            published = config.changed() => return Some(published),
        };
        if let Some(request) = self.waiting.pop_front() {
            self.spawn(request);
        }
        match saved? {
            // The save published before it returned; read the state published now.
            Ok(()) => self.config.as_mut().map(ConfigFollow::current),
            Err(error) => {
                tracing::warn!(%error, "config save task failed");
                None
            }
        }
    }
}

/// Publishes the config the owner published: a no-op when this Session already shows it.
pub(super) fn publish(live: &mut LiveSession, state: Arc<ConfigState>) {
    if live
        .session()
        .live()
        .config()
        .is_some_and(|shown| Arc::ptr_eq(shown, &state))
    {
        return;
    }
    live.change(|draft| draft.emit(LiveChange::Config(state)));
}
