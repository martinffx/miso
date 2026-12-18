//! The config owner: the one config state every root follows, and the lock that orders saves.

use crate::config::{
    ConfigState, LoadedConfig, ModelNames, ProviderTable, SavedDefaults, SettingKey,
};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::watch;

/// The config every root publishes: one state, replaced whenever any root finishes a save.
#[derive(Clone)]
pub(crate) struct ConfigOwner {
    state: Arc<watch::Sender<Arc<ConfigState>>>,
    /// Held while a save reads, edits and replaces the file, so two roots never interleave.
    saving: Arc<Mutex<()>>,
    /// The models.dev model names read at startup, passed to each save's saved defaults.
    model_names: Arc<ModelNames>,
    /// The Provider Table the daemon started with: a saved model must be one it can build.
    providers: Arc<ProviderTable>,
}

impl ConfigOwner {
    pub(crate) fn new(
        state: ConfigState,
        providers: ProviderTable,
        model_names: ModelNames,
    ) -> Self {
        Self {
            state: Arc::new(watch::Sender::new(Arc::new(state))),
            saving: Arc::default(),
            model_names: Arc::new(model_names),
            providers: Arc::new(providers),
        }
    }

    /// The Provider Table the daemon started with.
    pub(crate) fn providers(&self) -> Arc<ProviderTable> {
        Arc::clone(&self.providers)
    }

    /// The models.dev model names read at startup.
    pub(crate) fn model_names(&self) -> Arc<ModelNames> {
        Arc::clone(&self.model_names)
    }

    /// A reader that has seen the state as of now.
    pub(crate) fn follow(&self) -> ConfigFollow {
        ConfigFollow {
            owner: self.clone(),
            seen: self.state.subscribe(),
        }
    }

    /// A receiver of the state, for a reader that only needs its current value.
    pub(crate) fn watch(&self) -> watch::Receiver<Arc<ConfigState>> {
        self.state.subscribe()
    }

    /// Publishes a config re-read from disk (`/reload`), under the same lock as saves so the
    /// order the file changed in is the order every root sees.
    pub(crate) fn publish_loaded(&self, path: &Path, loaded: &LoadedConfig) {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let next = Arc::new(ConfigState::new(
            loaded.saved.clone(),
            loaded.env_locks.clone(),
            path,
        ));
        self.state.send_replace(next);
    }

    /// Runs `write` (a save that reads, edits and replaces the config file) under the save lock
    /// and publishes its outcome before releasing it, so the order the file changed in is the
    /// order every root sees: the new Saved Defaults with `save_error` cleared, or the failure as
    /// `save_error`. Applied to the state now, since another root's save may have moved it.
    pub(crate) fn save(
        &self,
        key: SettingKey,
        write: impl FnOnce() -> Result<SavedDefaults, String>,
    ) {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let outcome = write();
        self.state.send_modify(|state| {
            let mut next = (**state).clone();
            match outcome {
                Ok(saved) => {
                    next.saved = Arc::new(saved);
                    next.save_error = None;
                }
                Err(message) => next.save_error = Some(Arc::new((key, message))),
            }
            *state = Arc::new(next);
        });
    }
}

/// One root's handle on the config owner: reads the state not yet seen and reports its saves.
pub(crate) struct ConfigFollow {
    owner: ConfigOwner,
    seen: watch::Receiver<Arc<ConfigState>>,
}

impl ConfigFollow {
    /// The owner's state now, marked seen.
    pub(crate) fn current(&mut self) -> Arc<ConfigState> {
        self.seen.borrow_and_update().clone()
    }

    /// The next state published by any root, marked seen.
    pub(crate) async fn changed(&mut self) -> Arc<ConfigState> {
        // The owner is held by this follow, so its sender never drops and this does not fail.
        if self.seen.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        self.current()
    }

    /// The owner, for a save running off the loop.
    pub(crate) fn owner(&self) -> ConfigOwner {
        self.owner.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SettingKey;
    use std::sync::mpsc;
    use std::thread;

    fn saved_with(owner: &ConfigOwner, theme: &str) -> SavedDefaults {
        let mut saved = (*owner.follow().current().saved).clone();
        saved.theme = theme.into();
        saved
    }

    #[test]
    fn a_later_save_is_published_after_the_earlier_one_it_waited_for() {
        let owner = ConfigOwner::new(
            ConfigState::for_test(Default::default(), std::path::Path::new("miso.toml")),
            ProviderTable::built_in(),
            ModelNames::default(),
        );
        let first = saved_with(&owner, "first");
        let second = saved_with(&owner, "second");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        // The first save holds the lock until released; the second can only start after it.
        let slow = thread::spawn({
            let owner = owner.clone();
            move || {
                owner.save(SettingKey::Theme, || {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(first)
                })
            }
        });
        started_rx.recv().unwrap();
        let fast = thread::spawn({
            let owner = owner.clone();
            let second = second.clone();
            move || owner.save(SettingKey::Theme, || Ok(second))
        });
        release_tx.send(()).unwrap();
        slow.join().unwrap();
        fast.join().unwrap();

        assert_eq!(owner.follow().current().saved.theme, second.theme);
    }
}
