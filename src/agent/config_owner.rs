//! The config owner: the one config state every root follows, and the lock that orders saves.

use crate::agent::mcp_permissions::ServerName;
use crate::config::{
    ConfigState, LoadedConfig, ModelNames, ProviderTable, SavedDefaults, SettingKey,
};
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

/// The config every root publishes: one state, replaced whenever any root finishes a save.
#[derive(Clone)]
pub(crate) struct ConfigOwner {
    state: Arc<watch::Sender<Arc<ConfigState>>>,
    /// Held while a save reads, edits and replaces the file, so two roots never interleave. It
    /// also holds the tables a save checks against, so a save reads them inside the lock and
    /// cannot check against a table that a `/reload` has just replaced.
    saving: Arc<Mutex<Tables>>,
}

/// What a save validates a setting against.
struct Tables {
    /// The Provider Table in force: a saved model must be one it can build.
    providers: Arc<ProviderTable>,
    /// The models.dev model names, passed to each save's saved defaults.
    model_names: Arc<ModelNames>,
}

impl ConfigOwner {
    pub(crate) fn new(
        state: ConfigState,
        providers: ProviderTable,
        model_names: ModelNames,
    ) -> Self {
        Self {
            state: Arc::new(watch::Sender::new(Arc::new(state))),
            saving: Arc::new(Mutex::new(Tables {
                providers: Arc::new(providers),
                model_names: Arc::new(model_names),
            })),
        }
    }

    fn tables(&self) -> MutexGuard<'_, Tables> {
        self.saving.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// Publishes a config re-read from disk (`/reload`) with the Provider Table and model names
    /// it was read against, under the same lock as saves so the order the file changed in is the
    /// order every root sees. A save may have changed the file since `loaded` was read, so the
    /// Saved Defaults are read again under the lock, against the new tables and with the servers
    /// that are off now; `loaded.saved` is published only when the file cannot be read.
    pub(crate) fn publish_loaded(
        &self,
        path: &Path,
        loaded: &LoadedConfig,
        model_names: ModelNames,
    ) {
        let mut tables = self.tables();
        tables.providers = Arc::new(loaded.config.providers.clone());
        tables.model_names = Arc::new(model_names);
        let off = self.state.borrow().saved.disabled_servers.clone();
        let saved = SavedDefaults::read(path, &tables.providers, &tables.model_names, &off)
            .unwrap_or_else(|_| loaded.saved.clone());
        let next = Arc::new(ConfigState::new(saved, loaded.env_locks.clone(), path));
        self.state.send_replace(next);
    }

    /// The servers that are off in the config published now.
    pub(crate) fn disabled_servers(&self) -> HashSet<ServerName> {
        self.state.borrow().saved.disabled_servers.clone()
    }

    /// Runs `write` (a save that reads, edits and replaces the config file, given the Provider
    /// Table and model names in force inside the lock) and publishes its outcome before
    /// releasing it, so the order the file changed in is the order every root sees: the new
    /// Saved Defaults with `save_error` cleared, or the failure as `save_error`. Applied to the
    /// state now, since another root's save may have moved it. A `write` that panics is a failure
    /// like any other.
    pub(crate) fn save(
        &self,
        key: SettingKey,
        write: impl FnOnce(&ProviderTable, &ModelNames) -> Result<SavedDefaults, String>,
    ) {
        let tables = self.tables();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            write(&tables.providers, &tables.model_names)
        }))
        .unwrap_or_else(|panic| {
            let panic = panic
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
            tracing::error!(%key, panic, "config save panicked");
            Err("the save failed unexpectedly, see the log".into())
        });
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

    /// The owner's state now, not marked seen: `changed` still yields it.
    pub(crate) fn newest(&self) -> Arc<ConfigState> {
        self.seen.borrow().clone()
    }

    /// Whether `changed` has a state to yield at once.
    pub(crate) fn has_unseen(&self) -> bool {
        self.seen.borrow().has_changed()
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
                owner.save(SettingKey::Theme, |_, _| {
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
            move || owner.save(SettingKey::Theme, |_, _| Ok(second))
        });
        release_tx.send(()).unwrap();
        slow.join().unwrap();
        fast.join().unwrap();

        assert_eq!(owner.follow().current().saved.theme, second.theme);
    }

    #[test]
    fn a_save_after_a_reload_sees_the_provider_table_the_reload_published() {
        use crate::config::{Config, Endpoint, ProviderDefinition, ProviderId};
        let path = std::path::Path::new("miso.toml");
        let owner = ConfigOwner::new(
            ConfigState::for_test(Default::default(), path),
            ProviderTable::built_in(),
            ModelNames::default(),
        );
        let cf = ProviderId::new("cf").unwrap();
        let mut config = Config::default();
        config.providers.with_definition(
            cf.clone(),
            ProviderDefinition::configured("https://gateway.example/v1", Endpoint::Responses, "T"),
        );
        let state = ConfigState::for_test(Default::default(), path);
        let loaded = LoadedConfig {
            config,
            saved: (*state.saved).clone(),
            env_locks: Default::default(),
            warnings: Vec::new(),
        };

        let mut seen = Vec::new();
        owner.save(SettingKey::Theme, |providers, _| {
            seen.push(providers.get(&cf).is_some());
            Ok(saved_with(&owner, "a"))
        });
        owner.publish_loaded(path, &loaded, ModelNames::default());
        owner.save(SettingKey::Theme, |providers, _| {
            seen.push(providers.get(&cf).is_some());
            Ok(saved_with(&owner, "b"))
        });

        assert_eq!(seen, [false, true]);
    }

    #[test]
    fn a_reload_read_before_a_save_publishes_the_file_as_the_save_left_it() {
        use crate::config::{Config, Setting};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("miso.toml");
        let entry = "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n";
        std::fs::write(
            &path,
            format!("model = \"cf/m\"\ntheme = \"old\"\n\n{entry}"),
        )
        .unwrap();
        let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
        let owner = ConfigOwner::new(
            ConfigState::for_test(Default::default(), &path),
            ProviderTable::built_in(),
            ModelNames::default(),
        );

        // The save runs after the reload read the file, against the table the owner still holds.
        owner.save(SettingKey::Theme, |providers, model_names| {
            let theme = Setting::Theme("new".into());
            crate::config::save(&path, &theme, providers, model_names, &Default::default())
                .map_err(|error| error.to_string())
        });
        owner.publish_loaded(&path, &loaded, ModelNames::default());

        let saved = owner.follow().current().saved.clone();
        assert_eq!(saved.theme, "new");
        assert_eq!(saved.model.to_string(), "cf/m");
    }

    #[test]
    fn a_panicking_save_publishes_save_error_and_a_later_save_clears_it() {
        let path = std::path::Path::new("miso.toml");
        let owner = ConfigOwner::new(
            ConfigState::for_test(Default::default(), path),
            ProviderTable::built_in(),
            ModelNames::default(),
        );
        let saved = owner.follow().current().saved.clone();

        owner.save(SettingKey::Theme, |_, _| panic!("boom"));

        let state = owner.follow().current();
        assert_eq!(state.saved, saved);
        let (key, message) = &**state.save_error.as_ref().expect("a save error");
        assert_eq!(*key, SettingKey::Theme);
        assert!(message.contains("failed unexpectedly"), "{message}");
        assert!(!message.contains("boom"), "{message}");

        owner.save(SettingKey::Theme, |_, _| Ok(saved_with(&owner, "later")));

        let state = owner.follow().current();
        assert_eq!(state.saved.theme, "later");
        assert_eq!(state.save_error, None);
    }
}
