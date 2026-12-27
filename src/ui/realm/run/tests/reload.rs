use super::*;
use crate::config::{Config, ConfigState, LoadedConfig};
use crate::protocol::Catalogs;
use crate::ui::store::agent::remote::Reloaded;
use crate::ui::store::ui::active_theme;

#[test]
fn applying_a_reload_updates_the_ui_theme_and_metadata() {
    let mut harness = UiHarness::new();
    let config = Config {
        theme: "dracula".into(),
        mode: "plan".into(),
        ..Config::default()
    };
    let state = ConfigState::for_test(Default::default(), std::path::Path::new("/cfg/miso.toml"));
    harness.model.apply_reload(Reloaded {
        catalogs: Catalogs::default(),
        config: LoadedConfig {
            config,
            saved: (*state.saved).clone(),
            env_locks: Default::default(),
            warnings: Vec::new(),
        },
        model_names: Default::default(),
    });

    assert_eq!(
        harness.model.ui.borrow().select(active_theme).as_str(),
        "dracula"
    );
    assert_eq!(harness.model.selection_metadata.current_theme, "dracula");
    assert_eq!(harness.model.selection_metadata.current_mode, "plan");
}

#[test]
fn applying_a_reload_gives_the_pickers_the_new_provider_table_and_model_names() {
    use crate::config::{Endpoint, ProviderDefinition, ProviderId};
    use crate::ui::store::ui::{model_names, provider_table};
    let mut harness = UiHarness::new();
    let cf = ProviderId::new("cf").unwrap();
    let mut config = Config::default();
    config.providers.with_definition(
        cf.clone(),
        ProviderDefinition::configured("https://gateway.example/v1", Endpoint::Responses, "T"),
    );
    let names = crate::config::ModelNames::new(std::collections::BTreeMap::from([(
        "cf".to_string(),
        vec!["fast".to_string()],
    )]));
    assert!(
        harness
            .model
            .ui
            .borrow()
            .select(provider_table)
            .get(&cf)
            .is_none()
    );

    let state = ConfigState::for_test(Default::default(), std::path::Path::new("/cfg/miso.toml"));
    harness.model.apply_reload(Reloaded {
        catalogs: Catalogs::default(),
        config: LoadedConfig {
            config,
            saved: (*state.saved).clone(),
            env_locks: Default::default(),
            warnings: Vec::new(),
        },
        model_names: names.clone(),
    });

    assert!(
        harness
            .model
            .ui
            .borrow()
            .select(provider_table)
            .get(&cf)
            .is_some()
    );
    assert_eq!(*harness.model.ui.borrow().select(model_names), names);
}
