use super::*;
use miso_client::Catalogs;
use miso_core::config::{Config, ConfigState, LoadedConfig};
use miso_core::view_state::{CursorShape, CursorStyle};
use miso_ui_store::agent::remote::Reloaded;
use miso_ui_store::ui::{active_theme, cursor_style};

#[test]
fn applying_a_reload_updates_the_ui_theme_cursor_and_metadata() {
    let mut harness = UiHarness::new();
    let cursor = CursorStyle {
        shape: CursorShape::Bar,
        blink: false,
    };
    let config = Config {
        theme: "dracula".into(),
        mode: "plan".into(),
        cursor,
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
    assert_eq!(harness.model.ui.borrow().select(cursor_style), cursor);
    assert_eq!(harness.model.selection_metadata.current_theme, "dracula");
    assert_eq!(harness.model.selection_metadata.current_mode, "plan");
}

#[test]
fn the_startup_cursor_reaches_the_ui_store() {
    let cursor = CursorStyle {
        shape: CursorShape::Underline,
        blink: false,
    };
    let terminal = FakeTerminal::default();
    let harness = UiHarness::build_with(terminal, FakeClock::new().clock(), |mut opts| {
        opts.selection_metadata.cursor = cursor;
        opts
    });
    assert_eq!(harness.model.ui.borrow().select(cursor_style), cursor);
}

#[test]
fn applying_a_reload_gives_the_pickers_the_new_provider_table_and_model_names() {
    use miso_core::config::{Endpoint, ProviderDefinition, ProviderId};
    use miso_ui_store::ui::{model_names, provider_table};
    let mut harness = UiHarness::new();
    let cf = ProviderId::new("cf").unwrap();
    let mut config = Config::default();
    config.providers.with_definition(
        cf.clone(),
        ProviderDefinition::configured("https://gateway.example/v1", Endpoint::Responses, "T"),
    );
    let names = miso_core::config::ModelNames::new(std::collections::BTreeMap::from([(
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

#[test]
fn applying_a_reload_keeps_where_picks_are_remembered() {
    use miso_core::frecency::Picks;
    use miso_core::recent_models::RecentModels;
    use miso_ui_views::PickStores;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recent-models.json");
    let commands = dir.path().join("command-picks.json");
    let mut harness = UiHarness::build_with(
        FakeTerminal::default(),
        FakeClock::new().clock(),
        |mut opts| {
            opts.selection_metadata.recent_models = Some(RecentModels::at(path.clone()));
            opts.selection_metadata.picks = Some(PickStores {
                commands: Picks::at(commands.clone()),
                files: Picks::at(dir.path().join("file-picks.json")),
            });
            opts
        },
    );
    let state = ConfigState::for_test(Default::default(), std::path::Path::new("/cfg/miso.toml"));
    harness.model.apply_reload(Reloaded {
        catalogs: Catalogs::default(),
        config: LoadedConfig {
            config: Config::default(),
            saved: (*state.saved).clone(),
            env_locks: Default::default(),
            warnings: Vec::new(),
        },
        model_names: Default::default(),
    });

    let kept = &harness.model.selection_metadata.recent_models;
    kept.as_ref().unwrap().record(&"openai/a".parse().unwrap());
    assert_eq!(RecentModels::at(path).list().len(), 1);

    harness.root(Session::default());
    for ch in "/plan ".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    let scores = Picks::at(commands).scores(DateTime::UNIX_EPOCH);
    assert!(scores.of("plan") > 0.0);
}
