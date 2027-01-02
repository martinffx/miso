//! Config saves: the env-lock refusal, the serialized save queue and publishing the shared config.
//!
//! The loop applies a `/config` Set live and asks here whether it may save: `request` refuses
//! (with a published error) when no config is loaded or an environment variable locks the key,
//! `SaveQueue::commit` starts the save once the live change took effect. A finished save goes to
//! the config owner, which every root follows: `SaveQueue::next` yields each config the owner
//! published, whichever root saved it, and `publish` puts it on the Session and hands it to the MCP
//! servers.

use super::{McpServers, send_error};
use crate::config_owner::ConfigFollow;
use miso_core::config;
use miso_core::config::{ConfigState, Setting};
use miso_core::mcp_permissions::ServerName;
use miso_core::protocol::AgentError;
use miso_core::types::LiveChange;
use miso_core::types::event::Rejection;
use miso_session::LiveSession;
use std::collections::{HashSet, VecDeque};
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
        self.running.spawn_blocking(move || {
            let write = |providers: &miso_core::config::ProviderTable,
                         model_names: &miso_core::config::ModelNames,
                         off: &HashSet<ServerName>| {
                config::save(&path, &setting, providers, model_names, off)
                    .map_err(|error| error.to_string())
            };
            match owner {
                // Saved and published under the owner's lock: another root saving the same file
                // waits, and its result cannot be published before this one. The tables and the
                // servers that are off are read inside that lock.
                Some(owner) => {
                    let current = owner.clone();
                    owner.save(key, |providers, model_names| {
                        write(providers, model_names, &current.disabled_servers())
                    });
                }
                // review-decision: with no config owner the save writes the file and publishes
                // nothing — only bare test loops (LoopConfig::new) run without an owner; every root
                // the Host starts has one. Reconsider if a production loop can run without a
                // ConfigFollow: then let SaveRequest carry the owner so this arm cannot exist.
                None => drop(write(
                    &miso_core::config::ProviderTable::built_in(),
                    &miso_core::config::ModelNames::default(),
                    &HashSet::new(),
                )),
            }
        });
    }

    /// True while a config can arrive. A loop with no config loaded never saves and has nothing
    /// to wait on.
    pub(super) fn listening(&self) -> bool {
        self.config.is_some()
    }

    /// The config the owner published last, which `next` still yields if it has not. None for a loop
    /// with no config loaded.
    pub(super) fn newest(&self) -> Option<Arc<ConfigState>> {
        self.config.as_ref().map(ConfigFollow::newest)
    }

    /// Whether the Session may show an older config than the user's last change: a save of this loop
    /// is running, or a published config has not been taken in. `next` then resolves, also when the
    /// save fails.
    pub(super) fn unsettled(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|config| !self.running.is_empty() || config.has_unseen())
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

/// Publishes the config the owner published and has the MCP servers follow it: what it makes of the
/// root's `.mcp.json` is published with it, also during a turn, and what it changes in the servers
/// waits for the turn to end. A no-op when this Session already shows it, so a config that arrives
/// by a save and by a `/reload` is followed once.
pub(super) async fn publish(live: &mut LiveSession, mcp: &mut McpServers, state: Arc<ConfigState>) {
    // Also of a loop asleep: only the Session's state is read.
    let excerpt = live.excerpt();
    let shown = excerpt.live().config();
    if shown.is_some_and(|shown| Arc::ptr_eq(shown, &state)) {
        return;
    }
    let servers = mcp.follow(&state).await;
    let excerpt = live.excerpt();
    let shown = excerpt.live().project_servers();
    let summary = (shown.map(|shown| &**shown) != mcp.summary())
        .then(|| mcp.summary().cloned().map(Arc::new));
    live.change(|draft| {
        // Before the config: a Client that waits for the config to show its approval then knows
        // already whether that approval is for the file as it is now.
        if let Some(summary) = summary {
            draft.emit(LiveChange::ProjectServers(summary));
        }
        draft.emit(LiveChange::Config(state));
        if let Some(servers) = servers {
            draft.emit(LiveChange::Mcp(Arc::new(servers)));
        }
    });
}
