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
            model_names: Default::default(),
        },
    });

    assert_eq!(
        harness.model.ui.borrow().select(active_theme).name,
        "dracula"
    );
    assert_eq!(harness.model.selection_metadata.current_theme, "dracula");
    assert_eq!(harness.model.selection_metadata.current_mode, "plan");
}
