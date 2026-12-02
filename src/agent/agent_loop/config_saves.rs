//! Config saves: the env-lock refusal, the serialized save queue and publishing a finished save.
//!
//! The loop applies a `/config` Set live and asks here whether it may save: `request` refuses
//! (with a published error) when no config is loaded or an environment variable locks the key,
//! `SaveQueue::commit` starts the save once the live change took effect, `SaveQueue::next` yields
//! each finished save and `publish` puts its result on the Session.

use super::send_error;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::AgentError;
use crate::agent::types::LiveChange;
use crate::agent::types::event::Rejection;
use crate::config::{self, SavedDefaults, Setting, SettingKey};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::task::{JoinError, JoinSet};

/// What a finished config save reports: the key it saved and the new Saved Defaults or the failure.
type SaveOutcome = (SettingKey, Result<SavedDefaults, String>);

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
/// config; children never reach here (`child_command_allowed`).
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
/// the previous one wrote and completions publish in order.
#[derive(Default)]
pub(super) struct SaveQueue {
    running: JoinSet<SaveOutcome>,
    waiting: VecDeque<SaveRequest>,
}

impl SaveQueue {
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
        self.running.spawn_blocking(move || {
            let outcome = config::save(&path, &setting).map_err(|error| error.to_string());
            (key, outcome)
        });
    }

    pub(super) fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    /// The next finished save, which starts the one queued behind it.
    pub(super) async fn next(&mut self) -> Option<Result<SaveOutcome, JoinError>> {
        let done = self.running.join_next().await;
        if let Some(request) = self.waiting.pop_front() {
            self.spawn(request);
        }
        done
    }
}

/// Publishes a finished save: the new Saved Defaults with `save_error` cleared, or the failure as
/// `save_error`. Applied to the config published now, since other settings may have moved it.
pub(super) fn publish(live: &mut LiveSession, joined: Result<SaveOutcome, JoinError>) {
    let (key, outcome) = match joined {
        Ok(done) => done,
        Err(error) => {
            tracing::warn!(%error, "config save task failed");
            return;
        }
    };
    let Some(state) = live.session().live().config().cloned() else {
        return;
    };
    let mut next = (*state).clone();
    match outcome {
        Ok(saved) => {
            next.saved = Arc::new(saved);
            next.save_error = None;
        }
        Err(message) => next.save_error = Some(Arc::new((key, message))),
    }
    live.change(|draft| draft.emit(LiveChange::Config(Arc::new(next))));
}
